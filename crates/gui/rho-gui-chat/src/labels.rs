//! Labels in the window (`chat.Label`): each a host's, a row of its own
//! in `Places` (`labeled:<endpoint>/<name>`) that narrows `Places` to the
//! threads it tags, and the commands that list, rename and remove them.
//! A label has no screen; what it is lives in its host's log.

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
            name: LabelName::parse(name).ok()?,
        })
    }
}

pub static LIST_LABELS: Spelling = Spelling {
    name: "list labels",
    aliases: &[("labels", 9), ("show labels", 7)],
    argument: None,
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
                move |frame, key| {
                    let done = format!(
                        "removed :{}",
                        mailbox.peek().label_shown(key.host, &key.name)
                    );
                    let call = mailbox.peek().remove_label(key.host, key.name);
                    called(frame, call, REMOVE_LABEL.name, done);
                },
            );
        }),
    ]
}

/// `tag thread` and `untag thread` on a host's thread: its labels whole,
/// with one more or one less.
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
    ask_label(frame, mailbox, what, typed, move |frame, key| {
        if key.host != thread.host {
            return frame.echo(format!("{what}: that label is another host's"));
        }
        let mailbox = mailbox.peek();
        let Some(chat) = mailbox.chat(thread.host) else {
            return frame.echo(format!("{what}: its host is not attached"));
        };
        let mut labels = chat.labels_of(chat.thread_of(thread.message)).to_vec();
        let shown = mailbox.label_shown(key.host, &key.name);
        let done = match add {
            true if labels.contains(&key.name) => return frame.echo(format!("already :{shown}")),
            true => {
                labels.push(key.name);
                format!("tagged :{shown}")
            }
            false if !labels.contains(&key.name) => return frame.echo(format!("not :{shown}")),
            false => {
                labels.retain(|label| *label != key.name);
                format!("untagged :{shown}")
            }
        };
        let root = ThreadId {
            host: thread.host,
            message: chat.thread_of(thread.message),
        };
        called(frame, mailbox.tag_thread(root, labels), what, done);
    });
}

/// `tag thread` and `untag thread` on a `🔒` thread: its tags are plain
/// names, sealed with it, which no host's labels are.
pub(crate) fn tag_local(frame: Frame, thread: LocalThreadId, typed: Option<String>, add: bool) {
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
        let name = match LabelName::parse(line.trim().trim_start_matches(':')) {
            Ok(name) => name,
            Err(why) => return frame.echo(format!("{what}: {why}")),
        };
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
}
